import test from 'node:test';
import assert from 'node:assert/strict';
import {updateManifest} from '../update_manifest.mjs';

test('the manifest names each package of the release with its signature',()=>{
  const manifest=updateManifest('v0.3.0','dkgv/cadpad',name=>`signature of ${name}\n`,new Date(0));
  assert.deepEqual(manifest,{
    version:'0.3.0',
    pub_date:'1970-01-01T00:00:00.000Z',
    platforms:{
      'darwin-aarch64':{url:'https://github.com/dkgv/cadpad/releases/download/v0.3.0/Cadpad-0.3.0-macos-arm64.app.tar.gz',signature:'signature of Cadpad-0.3.0-macos-arm64.app.tar.gz.sig'},
      'windows-x86_64':{url:'https://github.com/dkgv/cadpad/releases/download/v0.3.0/Cadpad-0.3.0-windows-x64-setup.exe',signature:'signature of Cadpad-0.3.0-windows-x64-setup.exe.sig'},
      'linux-x86_64':{url:'https://github.com/dkgv/cadpad/releases/tag/v0.3.0',signature:''},
    },
  });
  assert.throws(()=>updateManifest('v0.3.0','dkgv/cadpad',()=>''),/is empty/);
  assert.throws(()=>updateManifest('0.3.0','dkgv/cadpad',()=>'s'),/vX\.Y\.Z/);
});
