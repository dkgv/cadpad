import React,{useEffect,useMemo,useRef,useState} from 'react';
import {Icon} from './ui';
import {ChatHistory} from './chat-history';
import {DockArea,DockContent,group,groups,placeTabs,removeTab,updateGroup,type DockEdge,type DockNode,type DockTab} from './dock-layout';
import {DockDragProvider,type DockDragPayload,type DockTarget} from './dock-drag';

export type ChatOrigin='assistant'|'requirement';
export type ChatSummary={id:string;title:string;created_at:number;updated_at:number;message_count:number;/** Closed tabs stay in history until reopened. */archived?:boolean;/** Where the chat was started from. */origin?:ChatOrigin;usage?:{input_tokens:number;output_tokens:number;cached_input_tokens?:number;context_tokens?:number;next_message_tokens?:number;context_window?:number}};

export function chatTabIds(chats:ChatSummary[],activeId:string|null){
  const ids=chats.filter(chat=>!chat.archived).map(chat=>chat.id);
  if(activeId&&!ids.includes(activeId))ids.push(activeId);
  return ids.length?ids:[activeId||'new'];
}

export function tabActivity(id:string,ids:string[],pending:string[],unseen:ReadonlySet<string>):'pending'|'unseen'|undefined{
  if(pending.includes(id)||id==='new'&&pending.some(chat=>!ids.includes(chat)))return 'pending';
  return unseen.has(id)?'unseen':undefined;
}

/** Reconciles the dock with the open chat ids. A tab that is not in any pane yet
 * goes to the pane holding the active chat, else `preferredGroup` (the pane whose
 * + started it), else the first pane. The "new" placeholder is renamed in place
 * when its server id arrives, so a new chat never jumps to another pane. */
export function syncChatDock(tree:DockNode,ids:string[],activeId?:string|null,preferredGroup?:string):DockNode{
  const allowed=new Set(ids);
  let next=tree;
  const placed=new Set(groups(next).flatMap(pane=>pane.tabs));
  if(placed.has('new')&&!allowed.has('new')&&activeId&&allowed.has(activeId)&&!placed.has(activeId)&&(placed.size>1||ids.length===1)){
    const owner=groups(next).find(pane=>pane.tabs.includes('new'))!;
    next=updateGroup(next,owner.id,pane=>({...pane,tabs:pane.tabs.map(tab=>tab==='new'?activeId:tab),active:pane.active==='new'?activeId:pane.active}));
  }
  for(const id of groups(next).flatMap(pane=>pane.tabs))if(!allowed.has(id))next=removeTab(next,id);
  const panes=groups(next).filter(pane=>pane.tabs.length);
  if(!panes.length)return group(ids,activeId&&ids.includes(activeId)?activeId:ids[0]??null);
  const present=new Set(panes.flatMap(pane=>pane.tabs));
  for(const id of ids){
    if(present.has(id))continue;
    const target=panes.find(pane=>pane.tabs.includes(activeId||''))??panes.find(pane=>pane.id===preferredGroup)??panes[0];
    next=placeTabs(next,[id],target.id,'center',undefined,activeId===id?id:target.active??id);
  }
  if(activeId&&ids.includes(activeId)){
    const owner=groups(next).find(pane=>pane.tabs.includes(activeId));
    if(owner&&owner.active!==activeId)next=updateGroup(next,owner.id,pane=>({...pane,active:activeId}));
  }
  return next;
}

export function AssistantChatDock({
  workspaceKey,
  chats,
  activeId,
  busy,
  pendingChatIds=[],
  landedChat=null,
  panelOpen=true,
  hosts,
  renderChat,
  onVisibleChats,
  onNew,
  onSelect,
  onClose,
  onDiscardDraft,
  onRestore,
}:{
  workspaceKey:string;
  chats:ChatSummary[];
  activeId:string|null;
  busy:boolean;
  pendingChatIds?:string[];
  landedChat?:{id:string;seq:number}|null;
  panelOpen?:boolean;
  hosts:Record<string,HTMLElement>;
  renderChat:(chatId:string)=>React.ReactNode;
  onVisibleChats:(ids:string[])=>void;
  onNew:()=>Promise<boolean>;
  onSelect:(id:string)=>Promise<boolean>;
  onClose:(id:string)=>Promise<boolean>;
  onDiscardDraft?:(id:string)=>void;
  onRestore:(id:string)=>Promise<boolean>;
}){
  const dock=useRef<HTMLDivElement>(null);
  const [emptyClosed,setEmptyClosed]=useState(false);
  const [closingIds,setClosingIds]=useState<string[]>([]);
  const closingSet=useMemo(()=>new Set(closingIds),[closingIds]);
  const ids=useMemo(()=>chatTabIds(chats,activeId).filter(id=>!closingSet.has(id)&&(!emptyClosed||chats.some(chat=>chat.id===id&&chat.message_count>0))),[chats,activeId,closingSet,emptyClosed]);
  const reopenHandled=useRef(true);
  const workspaceRef=useRef(workspaceKey);
  workspaceRef.current=workspaceKey;
  const closeQueue=useRef(Promise.resolve());
  const closingInFlight=useRef(0);
  useEffect(()=>{
    if(!panelOpen){
      reopenHandled.current=ids.length>0;
      return;
    }
    if(reopenHandled.current)return;
    if(ids.length){
      reopenHandled.current=true;
      return;
    }
    if(busy)return;
    reopenHandled.current=true;
    void onNew().then(created=>{if(created)setEmptyClosed(false);});
  },[panelOpen,ids.length,busy,onNew]);
  useEffect(()=>{dock.current?.dispatchEvent(new CustomEvent('cadpad-chat-tabs-change',{bubbles:true,detail:{count:ids.length}}));},[ids.length,workspaceKey]);
  const [tree,setTree]=useState<DockNode>(()=>group(ids,activeId&&ids.includes(activeId)?activeId:ids[0]??null));
  const [removed,setRemoved]=useState<string|null>(null);
  const [focusedGroup,setFocusedGroup]=useState<string|undefined>();
  // The pane a new chat should open in: the one whose + was pressed, or the focused one.
  const newChatGroup=useRef<string|undefined>(undefined);
  const [unseen,setUnseen]=useState<Set<string>>(()=>new Set());
  const seenRef=useRef<(id:string)=>boolean>(()=>false);
  useEffect(()=>{setEmptyClosed(false);setClosingIds([]);closingInFlight.current=0;closeQueue.current=Promise.resolve();setTree(current=>syncChatDock(current,ids,activeId));setRemoved(null);setFocusedGroup(undefined);setUnseen(new Set());},[workspaceKey]);
  useEffect(()=>{if(!removed)return;const timer=window.setTimeout(()=>setRemoved(null),6000);return()=>window.clearTimeout(timer);},[removed]);
  useEffect(()=>{setTree(current=>syncChatDock(current,ids,activeId,newChatGroup.current));},[ids.join('\0'),activeId]);
  const visibleIds=groups(tree).flatMap(pane=>pane.active&&ids.includes(pane.active)?[pane.active]:[]);
  const visibleKey=JSON.stringify(visibleIds);
  seenRef.current=id=>panelOpen&&visibleIds.includes(id);
  const openIds=useRef(ids);
  openIds.current=ids;
  useEffect(()=>{onVisibleChats(visibleIds);},[visibleKey,onVisibleChats]);
  useEffect(()=>{
    if(!landedChat?.id||seenRef.current(landedChat.id))return;
    // The new-chat tab keeps the id "new" until the server id arrives.
    if(!openIds.current.includes(landedChat.id)&&seenRef.current('new'))return;
    setUnseen(current=>{if(current.has(landedChat.id))return current;const next=new Set(current);next.add(landedChat.id);return next;});
  },[landedChat]);
  useEffect(()=>{
    if(!panelOpen)return;
    setUnseen(current=>{
      if(!current.size||!visibleIds.some(id=>current.has(id)))return current;
      const next=new Set(current);
      for(const id of visibleIds)next.delete(id);
      return next;
    });
  },[panelOpen,visibleKey]);
  const unseenKey=[...unseen].sort().join('\0');
  const tabs=useMemo(()=>{
    const titles=new Map(chats.map(chat=>[chat.id,chat.title]));
    const unread=new Set(unseenKey?unseenKey.split('\0'):[]);
    return Object.fromEntries(ids.map(id=>{
      const status=tabActivity(id,ids,pendingChatIds,unread);
      return [id,{id,title:titles.get(id)||(id===activeId?'New chat':'Chat'),icon:'chat' as const,...(status?{status}:{})} satisfies DockTab];
    }));
  },[ids,chats,activeId,pendingChatIds.join('\0'),unseenKey]);
  function drop(tab:string,_source:string,target:string,edge:DockEdge,before?:string,payload?:DockDragPayload){
    if(busy)return;
    setTree(current=>{
      const incoming=(payload?.tabs||[tab]).filter(id=>ids.includes(id));
      if(!incoming.length||!groups(current).some(pane=>pane.id===target))return current;
      const active=incoming.includes(tab)?tab:incoming[0];
      return placeTabs(current,incoming,target,edge,edge==='center'?before:undefined,active);
    });
  }
  async function focus(groupId:string,tab:string){
    if(tab!==activeId&&tab!=='new'&&!await onSelect(tab))return false;
    setFocusedGroup(groupId);
    setUnseen(current=>{if(!current.has(tab))return current;const next=new Set(current);next.delete(tab);return next;});
    setTree(current=>updateGroup(current,groupId,pane=>pane.active===tab?pane:{...pane,active:tab}));
    return true;
  }
  function closeMany(targets:string[]){
    if(busy&&!closingInFlight.current)return;
    const closing=[...new Set(targets.filter(id=>ids.includes(id)))];
    if(!closing.length)return;
    const coversAll=ids.every(id=>closing.includes(id));
    const persisted=closing.filter(tab=>chats.some(chat=>chat.id===tab&&chat.message_count>0));
    const closesActiveDraft=activeId&&closing.includes(activeId)&&!persisted.includes(activeId);
    if(coversAll||closesActiveDraft)setEmptyClosed(true);
    for(const tab of closing)if(!persisted.includes(tab))onDiscardDraft?.(tab);
    if(persisted.length)setClosingIds(current=>[...new Set([...current,...persisted])]);
    setTree(current=>{
      let next=current;
      for(const tab of closing)next=removeTab(next,tab);
      return next;
    });
    if(!persisted.length)return;
    closingInFlight.current+=1;
    const workspace=workspaceKey;
    closeQueue.current=closeQueue.current.then(async()=>{
      try{
        for(let index=0;index<persisted.length;index++){
          const tab=persisted[index];
          const ok=await onClose(tab);
          if(workspaceRef.current!==workspace)return;
          if(ok){
            setClosingIds(current=>current.filter(id=>id!==tab));
            setRemoved(tab);
          }else{
            const remaining=new Set(persisted.slice(index));
            setClosingIds(current=>current.filter(id=>!remaining.has(id)));
            if(coversAll)setEmptyClosed(false);
            return;
          }
        }
      }finally{
        closingInFlight.current=Math.max(0,closingInFlight.current-1);
      }
    });
  }
  async function startNew(groupId?:string){
    if(busy)return;
    const target=groupId??focusedGroup??groups(tree).find(pane=>pane.tabs.includes(activeId||''))?.id;
    newChatGroup.current=target;
    if(target)setFocusedGroup(target);
    if(await onNew())setEmptyClosed(false);
  }
  const handlersRef=useRef({closeMany,startNew,visibleIds});
  handlersRef.current={closeMany,startNew,visibleIds};
  const hostsRef=useRef(hosts);
  hostsRef.current=hosts;
  const treeRef=useRef(tree);
  treeRef.current=tree;
  useEffect(()=>{
    const handler=(event:Event)=>{
      const id=(event as CustomEvent<{chatId:string}>).detail?.chatId;
      if(dock.current?.contains(event.target as Node)&&id&&handlersRef.current.visibleIds.includes(id))handlersRef.current.closeMany([id]);
    };
    // Slash commands (`/new`, `/clear`) in a chat composer start a chat exactly like the + button.
    const create=(event:Event)=>{
      if(!dock.current?.contains(event.target as Node))return;
      const chatId=Object.entries(hostsRef.current).find(([,host])=>host.contains(event.target as Node))?.[0];
      const owner=chatId?groups(treeRef.current).find(pane=>pane.tabs.includes(chatId))?.id:undefined;
      void handlersRef.current.startNew(owner);
    };
    document.addEventListener('cadpad-close-chat',handler);
    document.addEventListener('cadpad-new-chat',create);
    return()=>{document.removeEventListener('cadpad-close-chat',handler);document.removeEventListener('cadpad-new-chat',create);};
  },[]);
  return <DockDragProvider onDrop={(payload:DockDragPayload,target:DockTarget)=>{if(payload.area==='chats'&&target.area==='chats')drop(payload.active,payload.area,target.group,target.edge,target.before,payload);}}>
    <div ref={dock} className="assistant-chat-dock">
      <DockArea
        area="chats"
        tree={tree}
        tabs={tabs}
        hosts={hosts}
        focused={focusedGroup??groups(tree).find(pane=>pane.tabs.includes(activeId||''))?.id}
        onFocus={(groupId,tab)=>{void focus(groupId,tab);}}
        onChange={setTree}
        onDrop={(tab,source,groupId,edge,before)=>drop(tab,source,groupId,edge,before)}
        onClose={ids=>{void closeMany(ids);}}
        extra={pane=><><button type="button" className="icon-button" disabled={busy} title="New chat" aria-label="New chat" onClick={()=>void startNew(pane.id)}><Icon name="plus" size={14}/></button><ChatHistory key={workspaceKey} chats={chats} activeId={activeId} busy={busy} onSelect={async id=>{const owner=groups(tree).find(pane=>pane.tabs.includes(id));if(owner)return focus(owner.id,id);if(!chats.some(chat=>chat.id===id&&chat.archived))return false;if(!await onRestore(id))return false;setRemoved(current=>current===id?null:current);return onSelect(id);}}/></>}
      />
      <div className="chat-removal" hidden={!removed}>Chat removed. <button type="button" disabled={busy} onClick={async()=>{if(removed&&await onRestore(removed))setRemoved(null);}}>Undo</button></div>
      {busy&&<span className="visually-hidden">Wait for the assistant to finish or stop it before changing chats.</span>}
      {visibleIds.map(id=>hosts[id]&&<DockContent key={`${workspaceKey}:${id}`} host={hosts[id]}>{renderChat(id)}</DockContent>)}
    </div>
  </DockDragProvider>;
}
