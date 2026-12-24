#!/usr/bin/env node
/**
 * Print the latest.json that tells installed copies of Cadpad about a release:
 *
 *   node scripts/update_manifest.mjs vX.Y.Z OWNER/REPOSITORY SIGNATURE_DIRECTORY
 *
 * The directory holds the .sig file of each package that Cadpad installs itself.
 */
import fs from 'node:fs';
import path from 'node:path';
import {pathToFileURL} from 'node:url';

export function updateManifest(tag,repository,signatureOf,date=new Date()){
  const version=/^v(\d+\.\d+\.\d+)$/.exec(tag)?.[1];
  if(!version)throw new Error(`Expected a vX.Y.Z tag, got ${tag}`);
  const release=`https://github.com/${repository}/releases`;
  const installed=name=>{
    const signature=signatureOf(`${name}.sig`).trim();
    if(!signature)throw new Error(`${name}.sig is empty`);
    return {url:`${release}/download/${tag}/${name}`,signature};
  };
  return {
    version,
    pub_date:date.toISOString(),
    platforms:{
      'darwin-aarch64':installed(`Cadpad-${version}-macos-arm64.app.tar.gz`),
      'windows-x86_64':installed(`Cadpad-${version}-windows-x64-setup.exe`),
      // Cadpad only reads the version here, and opens the release page.
      'linux-x86_64':{url:`${release}/tag/${tag}`,signature:''},
    },
  };
}

if(import.meta.url===pathToFileURL(process.argv[1]).href){
  const [tag,repository,directory]=process.argv.slice(2);
  if(!directory)throw new Error('Usage: update_manifest.mjs TAG OWNER/REPOSITORY SIGNATURE_DIRECTORY');
  const manifest=updateManifest(tag,repository,name=>fs.readFileSync(path.join(directory,name),'utf8'));
  console.log(JSON.stringify(manifest,null,2));
}
