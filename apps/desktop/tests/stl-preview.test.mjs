import assert from 'node:assert/strict';
import test from 'node:test';
import {fileURLToPath} from 'node:url';
import {build} from 'esbuild';

const source=fileURLToPath(new URL('../../../packages/viewer/src/stl-preview.ts',import.meta.url));

/** The real scene code with a renderer that only counts its draws. */
async function load(){
  const result=await build({entryPoints:[source],bundle:true,write:false,format:'esm',platform:'node',plugins:[{name:'renderer',setup(builder){
    builder.onResolve({filter:/^three$/},args=>args.namespace==='stub'?undefined:{path:'three',namespace:'stub'});
    builder.onLoad({filter:/.*/,namespace:'stub'},()=>({resolveDir:fileURLToPath(new URL('.',import.meta.url)),contents:`
      export * from 'three';
      export class WebGLRenderer{
        domElement={clientWidth:0,clientHeight:0,remove(){}};
        setSize(width,height){this.domElement.clientWidth=width;this.domElement.clientHeight=height;}
        render(scene){globalThis.__draws.push(scene.children.filter(child=>child.isMesh).length);}
        dispose(){} forceContextLoss(){}
      }`}));
  }}]});
  return import(`data:text/javascript;base64,${Buffer.from(result.outputFiles[0].contents).toString('base64')}`);
}

test('the STL preview draws on change, not on every frame',async context=>{
  const {stlPreviewViewport}=await load();
  context.mock.timers.enable({apis:['setTimeout']});
  const draws=globalThis.__draws=[];
  let queue=[],resized;
  const replaced={
    requestAnimationFrame:callback=>queue.push(callback),
    cancelAnimationFrame(){},
    document:{hidden:false,addEventListener(){},removeEventListener(){}},
    ResizeObserver:class{constructor(callback){resized=callback;}observe(){}disconnect(){}},
  };
  const saved=Object.fromEntries(Object.keys(replaced).map(key=>[key,Object.getOwnPropertyDescriptor(globalThis,key)]));
  for(const [key,value] of Object.entries(replaced))Object.defineProperty(globalThis,key,{value,configurable:true,writable:true});
  context.after(()=>{
    for(const [key,descriptor] of Object.entries(saved)){if(descriptor)Object.defineProperty(globalThis,key,descriptor);else delete globalThis[key];}
    delete globalThis.__draws;
  });
  const frames=count=>{for(let i=0;i<count;i++){const due=queue;queue=[];for(const callback of due)callback(i*16);}};
  const container={clientWidth:400,clientHeight:300,style:{},appendChild(){}};
  let shown=0;
  const chunk=()=>new Float32Array([0,0,0,1,0,0,0,1,0]).buffer;

  const viewport=stlPreviewViewport(container,()=>shown++);
  viewport.add(chunk());
  frames(120);
  assert.deepEqual(draws,[1],'an unchanged preview is drawn once');
  assert.equal(shown,1);

  for(let i=0;i<20;i++){viewport.add(chunk());frames(1);}
  assert.equal(draws.length,1,'streamed chunks wait for a shared redraw');
  context.mock.timers.tick(200);
  frames(120);
  assert.deepEqual(draws,[1,21],'the shared redraw includes every chunk');

  resized();
  frames(120);
  assert.equal(draws.length,3,'a resize redraws once');

  viewport.add(chunk());
  viewport.dispose();
  context.mock.timers.tick(1000);
  frames(10);
  assert.equal(draws.length,3,'nothing is drawn after disposal');
});
