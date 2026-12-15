/**
 * Roving keyboard navigation for native Explorer trees (G06). Rows opt in with
 * `data-native-row`; the DOM order of those rows is the visible tree order.
 */

export const TREE_ROW_SELECTOR='[data-native-row]';

export function treeRows(container:HTMLElement|null):HTMLElement[]{
  if(!container)return [];
  return [...container.querySelectorAll<HTMLElement>(TREE_ROW_SELECTOR)]
    .filter(row=>!row.hasAttribute('disabled')&&!row.closest('[hidden]'));
}

/** Target row for a navigation key, or null when the key is not a navigation key. */
export function treeNavigationTarget(rows:HTMLElement[],current:HTMLElement|null,key:string):HTMLElement|null{
  if(!rows.length)return null;
  const at=current?rows.indexOf(current):-1;
  switch(key){
    case 'ArrowDown':return rows[Math.min(rows.length-1,at+1)]??rows[0];
    case 'ArrowUp':return rows[Math.max(0,at-1)]??rows[0];
    case 'Home':return rows[0];
    case 'End':return rows[rows.length-1];
    default:return null;
  }
}

/** Move focus for a navigation key. Returns true when focus moved. */
export function moveTreeFocus(container:HTMLElement|null,key:string,current:HTMLElement|null=document.activeElement as HTMLElement|null){
  const target=treeNavigationTarget(treeRows(container),current,key);
  if(!target||target===current)return false;
  target.focus();
  return true;
}

/**
 * Large trees: keep the first `limit` rows and report the rest so the caller can
 * offer "Show more" instead of mounting thousands of rows.
 */
export function rowBudget<T>(rows:T[],limit:number){
  const capped=Math.max(1,limit);
  return {rows:rows.slice(0,capped),hidden:Math.max(0,rows.length-capped)};
}
