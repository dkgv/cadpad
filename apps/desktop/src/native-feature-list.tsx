/**
 * Distinct rendering for native model items (G01): ordinary features, generators,
 * generated children, linked definitions, instances and imported assets each get
 * their own kind, owner line and read-only reason.
 */
import React from 'react';
import {Icon} from './ui';
import {describeNativeItem,NATIVE_ITEM_LABEL,type NativeItem,type NativeItemKind} from './native-features';

const KIND_ICON:Record<NativeItemKind,React.ComponentProps<typeof Icon>['name']>={
  feature:'cube',generator:'sparkles',generatedChild:'grid',linkedDefinition:'chain',
  instance:'import',importedAsset:'file',
};

export function NativeFeatureList({items,selected,onSelect,onOpenDefinition,disabled}:{
  items:NativeItem[];
  selected?:string|null;
  onSelect?:(id:string)=>void;
  /** Open the shared definition behind a linked part. */
  onOpenDefinition?:(item:NativeItem)=>void;
  disabled?:boolean;
}){
  const render=(list:NativeItem[],depth:number):React.ReactNode=><ul className="native-items" data-depth={depth} aria-label={depth?'Generated steps':'Model items'}>
    {list.map(item=>{
      const editable=!item.readOnlyReason;
      return <li key={item.id} className={`native-item native-item-${item.kind}${selected===item.id?' selected':''}`}
        data-kind={item.kind} data-depth={depth} style={{paddingLeft:`${depth*12}px`}}>
        <button type="button" className="native-item-row" data-native-row={item.id} aria-pressed={selected===item.id}
          aria-label={`${NATIVE_ITEM_LABEL[item.kind]}, ${item.name}, ${describeNativeItem(item)}`}
          disabled={disabled} onClick={()=>onSelect?.(item.id)}>
          <Icon name={KIND_ICON[item.kind]} size={14}/>
          <span className="native-item-kind">{NATIVE_ITEM_LABEL[item.kind]}</span>
          <span className="native-item-name">{item.name}</span>
          {item.step!==undefined&&<small className="native-item-step">Step {item.step}</small>}
          {!editable&&<small className="native-item-readonly">Read-only</small>}
        </button>
        <p className="native-item-owner">{describeNativeItem(item)}</p>
        {item.kind==='linkedDefinition'&&onOpenDefinition&&
          <button type="button" className="native-row-action" disabled={disabled} onClick={()=>onOpenDefinition(item)}>Open definition</button>}
        {!!item.children?.length&&render(item.children,depth+1)}
      </li>;
    })}
  </ul>;
  return <div className="native-feature-list">{render(items,0)}</div>;
}
