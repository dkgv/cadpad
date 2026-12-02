export const MAX_ATTACHED_IMAGE=1024*1024;
export type AttachedImage={data:string;preview:string;name:string};
/** Encode a dropped laptop image as a bounded base64 PNG for agent_start. */
export async function encodeReferenceImage(file:File):Promise<AttachedImage>{
  if(!file.type.startsWith('image/'))throw new Error('Drop an image file to attach it to your next message.');
  const source='createImageBitmap' in globalThis?await createImageBitmap(file):await new Promise<HTMLImageElement>((resolve,reject)=>{
    const url=URL.createObjectURL(file),image=new Image();
    image.onload=()=>{URL.revokeObjectURL(url);resolve(image);};
    image.onerror=()=>{URL.revokeObjectURL(url);reject(new Error('Could not read that image.'));};
    image.src=url;
  });
  const canvas=document.createElement('canvas'),context=canvas.getContext('2d');
  if(!context)throw new Error('Could not prepare that image.');
  try{
    for(const scale of [1,.75,.5,.35,.25,.15]){
      canvas.width=Math.max(1,Math.round(source.width*scale));
      canvas.height=Math.max(1,Math.round(source.height*scale));
      context.clearRect(0,0,canvas.width,canvas.height);
      context.drawImage(source,0,0,canvas.width,canvas.height);
      const preview=canvas.toDataURL('image/png'),data=preview.slice(preview.indexOf(',')+1);
      if(data.length<=MAX_ATTACHED_IMAGE)return {data,preview,name:file.name||'reference.png'};
    }
  }finally{if('close' in source)(source as ImageBitmap).close();}
  throw new Error('That image is too large to attach (max 1 MiB).');
}
