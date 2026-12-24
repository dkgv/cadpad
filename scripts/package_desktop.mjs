#!/usr/bin/env node
/**
 * Build the Windows or Linux installers from an existing release build:
 *
 *   cargo build --locked --release -p cadpad-core -p cadpad-mcp -p cadpad-candidate-worker --bins
 *   node scripts/package_desktop.mjs OUTPUT_DIRECTORY
 *
 * The runtime files are laid out as crates/core/src/runtime.rs expects. macOS
 * has its own steps in .github/workflows/release.yml.
 */
import {rustNotices} from './rust_notices.mjs';
import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';

const root=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'..');
const windows=process.platform==='win32';
if(!windows&&process.platform!=='linux')throw new Error('This script packages Windows and Linux only');
const output=process.argv[2]&&path.resolve(process.argv[2]);
if(!output)throw new Error('Usage: package_desktop.mjs OUTPUT_DIRECTORY');
const target=path.resolve(process.env.CARGO_TARGET_DIR??path.join(root,'target'));
const suffix=windows?'.exe':'';
const slash=file=>file.split(path.sep).join('/');

const stage=fs.mkdtempSync(path.join(os.tmpdir(),'cadpad-stage-'));
const resources=path.join(stage,'resources');
for(const [name,folder] of [['cadpad-native-worker','worker/native'],['cadpad-mcp','mcp'],['cadpad-worker-guard','.']]){
  fs.mkdirSync(path.join(resources,folder),{recursive:true});
  const file=path.join(resources,folder,name+suffix);
  fs.copyFileSync(path.join(target,'release',name+suffix),file);
  if(!windows)fs.chmodSync(file,0o755);
}

const triple=/^host: (.+)$/m.exec(execFileSync('rustc',['-vV'],{encoding:'utf8'}))[1];
fs.writeFileSync(path.join(resources,'THIRD_PARTY_NOTICES.txt'),rustNotices(root,triple));

const linux=name=>path.join(root,'packaging/linux',name);
const files={
  '/usr/share/metainfo/app.cadpad.desktop.metainfo.xml':linux('app.cadpad.desktop.metainfo.xml'),
  '/usr/share/mime/packages/cadpad.xml':linux('cadpad-mime.xml'),
};
// Installed copies only accept an update signed with the updater key. Builds
// without the key still make ordinary installers.
const signed=windows&&!!process.env.TAURI_SIGNING_PRIVATE_KEY;
const bundle={
  active:true,
  createUpdaterArtifacts:signed,
  resources:{[`${slash(resources)}/`]:''},
  icon:['icons/32x32.png','icons/128x128.png','icons/128x128@2x.png','icons/icon.icns','icons/icon.ico'],
  category:'GraphicsAndDesign',
  shortDescription:'Build 3D models with an AI assistant',
  ...(windows?{
    targets:['nsis'],
    windows:{
      webviewInstallMode:{type:'downloadBootstrapper'},
      nsis:{installMode:'currentUser',installerHooks:path.join(root,'packaging/windows/installer.nsh')},
    },
  }:{
    targets:['deb','rpm'],
    linux:{
      deb:{section:'graphics',depends:['libdbus-1-3'],desktopTemplate:linux('Cadpad.desktop'),files,recommends:['gnome-keyring | kwalletmanager','xdg-utils']},
      rpm:{depends:['dbus-libs'],desktopTemplate:linux('Cadpad.desktop'),files,recommends:['xdg-utils'],postRemoveScript:linux('rpm-postremove.sh')},
    },
  }),
};
const config=path.join(stage,'tauri.json');
fs.writeFileSync(config,JSON.stringify({bundle}));
const cli=path.join(root,'node_modules/@tauri-apps/cli/tauri.js');
execFileSync(process.execPath,[cli,'build','--ci','--config',config],{cwd:path.join(root,'apps/desktop'),stdio:'inherit'});

const version=JSON.parse(fs.readFileSync(path.join(root,'package.json'),'utf8')).version;
fs.mkdirSync(output,{recursive:true});
const sums=[];
for(const [folder,extension,name] of windows
  ?[['nsis','.exe',`Cadpad-${version}-windows-${process.arch}-setup.exe`]]
  :[['deb','.deb',`Cadpad-${version}-linux-${process.arch}.deb`],['rpm','.rpm',`Cadpad-${version}-linux-${process.arch}.rpm`]]){
  const directory=path.join(target,'release/bundle',folder);
  const built=fs.readdirSync(directory).filter(file=>file.endsWith(extension)&&file.includes(version));
  if(built.length!==1)throw new Error(`Expected one ${extension} for ${version} in ${directory}, found ${built.length}`);
  fs.copyFileSync(path.join(directory,built[0]),path.join(output,name));
  if(signed)fs.copyFileSync(path.join(directory,`${built[0]}.sig`),path.join(output,`${name}.sig`));
  sums.push(`${createHash('sha256').update(fs.readFileSync(path.join(output,name))).digest('hex')}  ${name}\n`);
}
// Each platform has its own file, so uploads to one release do not collide.
fs.writeFileSync(path.join(output,`SHA256SUMS-${windows?'windows':'linux'}.txt`),sums.join(''));
fs.rmSync(stage,{recursive:true,force:true});
console.log(fs.readdirSync(output).map(file=>path.join(output,file)).join('\n'));
