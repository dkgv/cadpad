/** Licence texts of the Rust crates linked into the shipped programs. No network. */
import {execFileSync} from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const SHIPPED=['cadpad-desktop','cadpad-core','cadpad-mcp','cadpad-candidate-worker'];

export function rustNotices(root,target){
  const metadata=JSON.parse(execFileSync('cargo',['metadata','--format-version','1','--locked','--offline','--filter-platform',target],{cwd:root,maxBuffer:1<<28}));
  const packages=new Map(metadata.packages.map(item=>[item.id,item]));
  const nodes=new Map(metadata.resolve.nodes.map(node=>[node.id,node]));
  const linked=new Set(),queue=metadata.packages.filter(item=>!item.source&&SHIPPED.includes(item.name)).map(item=>item.id);
  if(queue.length!==SHIPPED.length)throw new Error('A shipped crate is missing from the workspace');
  while(queue.length){
    const id=queue.pop();if(linked.has(id))continue;linked.add(id);
    // Build and test dependencies are not in the programs.
    for(const dep of nodes.get(id).deps)if(dep.dep_kinds.some(kind=>kind.kind===null))queue.push(dep.pkg);
  }
  const texts=new Map(),lines=[];
  const crates=[...linked].map(id=>packages.get(id)).filter(item=>item.source).sort((a,b)=>a.name<b.name?-1:a.name>b.name?1:a.version<b.version?-1:1);
  for(const crate of crates){
    const folder=path.dirname(crate.manifest_path);
    const files=new Set(fs.readdirSync(folder).filter(name=>/^(licen[cs]e|copying|copyright|notice|unlicense)([._-].*)?$/i.test(name)&&fs.statSync(path.join(folder,name)).isFile()));
    if(crate.license_file)files.add(crate.license_file);
    if(!crate.license&&!files.size)throw new Error(`${crate.name} ${crate.version} states no licence`);
    lines.push(`${crate.name} ${crate.version} (${crate.license||'see text'})${files.size?'':' - no licence text in the package; '+(crate.repository||'no repository given')}`);
    for(const file of files){
      const text=fs.readFileSync(path.join(folder,file),'utf8').replace(/\r\n/g,'\n').trim();
      if(!texts.has(text))texts.set(text,[]);
      texts.get(text).push(`${crate.name} ${crate.version}`);
    }
  }
  const rule='='.repeat(78);
  return [`Cadpad contains these open source Rust packages.\n\n${lines.join('\n')}`,
    ...[...texts].map(([text,users])=>`${rule}\n${users.join(', ')}\n${rule}\n\n${text}`)].join('\n\n')+'\n';
}
