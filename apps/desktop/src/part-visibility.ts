/** The parts tree treats a single remaining visible instance as isolated. */
export function revisedVisibility(previous:string[],current:string[],hidden:ReadonlySet<string>){
  if(!hidden.size)return new Set<string>();
  const visible=previous.filter(id=>!hidden.has(id));
  if(visible.length===1){
    const focused=visible[0];
    return current.includes(focused)?new Set(current.filter(id=>id!==focused)):new Set<string>();
  }
  return new Set(current.filter(id=>hidden.has(id)));
}
