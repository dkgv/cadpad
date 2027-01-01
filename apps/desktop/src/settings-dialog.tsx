import React,{useEffect,useId,useState} from 'react';
import {SearchableModelSelect,type ModelOption} from './model-select';
import {Icon,type IconName} from './ui';
import {LENGTH_UNIT_LABEL,setLengthUnit,useLengthUnit,type LengthUnit} from './units';
import {ShortcutSettings} from './shortcut-settings';
import {KEY_STORE} from './platform';
import {accountInitials,accountPlanLabel,type CloudAccount} from './account-badge';

export type CliDetection={backend:string;installed:boolean;authenticated:boolean;path?:string;detail:string};
export type AgentSettings={provider:string;backend?:string;model:string;turn_timeout_minutes:number;max_reply_tokens?:number;configured:boolean;/** False for assistants that run in another program. */plans_available?:boolean;credential_storage:string;cli?:CliDetection[];bridge_available?:boolean};
export type CloudSettings={base_url:string;configured:boolean;credential_storage:string};
export type CloudDevice={id:string;device_id?:string;device_name?:string;name?:string;platform?:string;app_version?:string;last_used?:string;last_used_at?:string;current?:boolean};
/** One past image→CAD generation kept by Cadpad Cloud. */
export type CloudHistoryItem={id:string;filename?:string|null;prompt?:string|null;created_at?:string|null;status?:string|null};
export type CloudDevicesResponse={devices?:CloudDevice[];max_devices?:number};
export type ModelChoice={id:string;label:string};
export type McpSettings={config:unknown;bridge_installed:boolean;sessions:{id:string;client_name:string;connected:boolean;calls:number}[]};

const providers:[string,string][]=[
  ['anthropic_api','Anthropic API key'],
  ['antigravity_cli','Antigravity CLI'],
  ['cadpad_cloud','Cadpad Cloud'],
  ['claude_cli','Claude Code CLI'],
  ['codex_cli','Codex CLI'],
  ['cursor_cli','Cursor CLI'],
  ['opencode_cli','OpenCode CLI'],
  ['openrouter_api','OpenRouter API key'],
];

/** Closed composer label when a CLI keeps its own model, e.g. "Cursor CLI default". */
export function providerDefaultLabel(backend?:string){
  const name=providers.find(([value])=>value===backend)?.[1];
  return name?`${name} default`:'Provider default';
}

type SettingsTab='agent'|'general'|'shortcuts'|'account';

const settingsTabs:{id:SettingsTab;label:string;icon:IconName}[]=[
  {id:'general',label:'General',icon:'settings'},
  {id:'agent',label:'Agent',icon:'sparkles'},
  {id:'shortcuts',label:'Shortcuts',icon:'keyboard'},
  {id:'account',label:'Account',icon:'user'},
];

function StatusChip({tone,children}:{tone:'ok'|'warn'|'bad'|'neutral';children:React.ReactNode}){
  return <span className={`settings-chip is-${tone}`}>{children}</span>;
}

function formatDeviceLastUsed(raw?:string){
  if(!raw)return '';
  const date=new Date(raw);
  if(Number.isNaN(date.getTime()))return raw;
  const diffSeconds=Math.floor((Date.now()-date.getTime())/1000);
  if(diffSeconds<60)return 'just now';
  if(diffSeconds<3600)return `${Math.floor(diffSeconds/60)}m ago`;
  if(diffSeconds<86400)return `${Math.floor(diffSeconds/3600)}h ago`;
  if(diffSeconds<86400*30)return `${Math.floor(diffSeconds/86400)}d ago`;
  return date.toLocaleDateString(undefined,{month:'short',day:'numeric',year:'numeric'});
}

function cliTone(item?:CliDetection):'ok'|'warn'|'bad'|'neutral'{
  if(!item)return 'neutral';
  if(!item.installed)return 'bad';
  if(!item.authenticated)return 'warn';
  return 'ok';
}

function cliLabel(item?:CliDetection){
  if(!item)return 'Checking…';
  if(!item.installed)return 'Not installed';
  if(!item.authenticated)return 'Needs sign-in';
  return 'Ready';
}

type Props={
  open:boolean;
  dialogRef:React.RefObject<HTMLDialogElement|null>;
  agentBackend:string;
  modelId:string;
  apiKey:string;
  savingProvider:boolean;
  cleaningCache:boolean;
  /** Deleted models kept by the open project; null without a saved project. */
  trashCount:number|null;
  providerSettings:AgentSettings|null;
  cloudSettings:CloudSettings|null;
  cloudAccount:CloudAccount|null;
  cloudDevices?:CloudDevicesResponse|null;
  cloudDevicesLoading?:boolean;
  cloudHistory?:CloudHistoryItem[];
  revokingDeviceId?:string|null;
  signingInCloud:boolean;
  mcpSettings:McpSettings|null;
  models:ModelChoice[]|null;
  onClose:()=>void;
  onBackend:(value:string)=>void;
  onModel:(value:string)=>void;
  onApiKey:(value:string)=>void;
  onSave:()=>void;
  onSaveTurnTimeout:(minutes:number)=>Promise<boolean>;
  onSaveMaxReplyTokens:(tokens:number)=>Promise<boolean>;
  onForgetKey:()=>void;
  onSignInCloud:()=>void;
  onForgetCloudKey:()=>void;
  onRevokeDevice?:(device:CloudDevice)=>void;
  onOpenHistory?:(item:CloudHistoryItem)=>void;
  onRecheck:()=>void;
  onCleanCache:()=>void;
  onEmptyTrash:()=>void;
  onExternalOpen:(open:boolean)=>void;
  onDisconnect:(sessionId:string)=>void;
  onError:(message:string)=>void;
};

export function SettingsDialog({
  open,dialogRef,agentBackend,modelId,apiKey,savingProvider,cleaningCache,trashCount,providerSettings,cloudSettings,cloudAccount,cloudDevices=null,cloudDevicesLoading=false,cloudHistory=[],revokingDeviceId=null,signingInCloud,mcpSettings,models,
  onClose,onBackend,onModel,onApiKey,onSave,onSaveTurnTimeout,onSaveMaxReplyTokens,onForgetKey,onSignInCloud,onForgetCloudKey,onRevokeDevice,onOpenHistory,onRecheck,onCleanCache,onEmptyTrash,onExternalOpen,onDisconnect,onError,
}:Props){
  const [copied,setCopied]=useState(false);
  const [tab,setTab]=useState<SettingsTab>('agent');
  const [turnTimeoutDraft,setTurnTimeoutDraft]=useState<string|null>(null);
  const [savingTurnTimeout,setSavingTurnTimeout]=useState(false);
  const savedTurnTimeout=providerSettings?.turn_timeout_minutes;
  const draftMinutes=Number(turnTimeoutDraft);
  const canSaveTurnTimeout=!savingProvider&&!savingTurnTimeout&&turnTimeoutDraft!==null&&draftMinutes!==savedTurnTimeout;
  const turnTimeoutHelpId=useId();
  const [replyTokensDraft,setReplyTokensDraft]=useState<string|null>(null);
  const [savingReplyTokens,setSavingReplyTokens]=useState(false);
  const savedReplyTokens=providerSettings?.max_reply_tokens;
  const draftReplyTokens=Number(replyTokensDraft);
  const canSaveReplyTokens=!savingProvider&&!savingReplyTokens&&replyTokensDraft!==null&&Number.isInteger(draftReplyTokens)&&draftReplyTokens>=1024&&draftReplyTokens<=200000&&draftReplyTokens!==savedReplyTokens;
  const replyTokensHelpId=useId();
  const lengthUnit=useLengthUnit();
  const cli=providerSettings?.cli?.find(item=>item.backend===agentBackend);
  const managed=agentBackend==='cadpad_cloud';
  const api=agentBackend==='anthropic_api'||agentBackend==='openrouter_api';
  const apiLabel=agentBackend==='openrouter_api'?'OpenRouter':'Anthropic';
  const bridgeOk=!!providerSettings?.bridge_available;
  const saveDisabled=savingProvider||savingTurnTimeout||(!managed&&(api?!modelId.trim():!bridgeOk));
  const mcpJson=mcpSettings?JSON.stringify(mcpSettings.config,null,2):'';

  useEffect(()=>{if(!copied)return;const timer=window.setTimeout(()=>setCopied(false),1600);return()=>window.clearTimeout(timer);},[copied]);
  // Each opening starts on the Agent tab; leaving the dialog releases the live MCP session feed.
  useEffect(()=>{if(!open){setTab('agent');setTurnTimeoutDraft(null);setReplyTokensDraft(null);}},[open]);
  useEffect(()=>{onExternalOpen(open&&tab==='agent');},[open,tab,onExternalOpen]);
  const catalog=models??[];
  const known=!!modelId&&catalog.some(model=>model.id===modelId);
  const modelOptions:ModelOption[]=[
    ...(!api?[{value:'',label:'Provider default'}]:[]),
    ...(!!modelId&&!known?[{value:modelId,label:modelId}]:[]),
    ...catalog.map(model=>({value:model.id,label:model.label,detail:model.id===model.label?undefined:model.id})),
  ];

  function selectTab(next:SettingsTab){
    setTab(next);
  }

  function handleTabKey(event:React.KeyboardEvent<HTMLButtonElement>,id:SettingsTab){
    const index=settingsTabs.findIndex(item=>item.id===id);
    const next=event.key==='ArrowRight'?index+1:event.key==='ArrowLeft'?index-1:event.key==='Home'?0:event.key==='End'?settingsTabs.length-1:null;
    if(next===null)return;
    event.preventDefault();
    const target=settingsTabs[(next+settingsTabs.length)%settingsTabs.length];
    selectTab(target.id);
    document.getElementById(`settings-tab-${target.id}`)?.focus();
  }

  async function copyConfig(){
    if(!mcpJson)return;
    try{
      await navigator.clipboard.writeText(mcpJson);
      setCopied(true);
    }catch(error){
      onError(error instanceof Error?error.message:String(error));
    }
  }

  async function saveTurnTimeout(event:React.FormEvent<HTMLFormElement>){
    event.preventDefault();
    if(!canSaveTurnTimeout)return;
    setSavingTurnTimeout(true);
    try{
      if(await onSaveTurnTimeout(draftMinutes))setTurnTimeoutDraft(null);
    }finally{
      setSavingTurnTimeout(false);
    }
  }

  async function saveReplyTokens(event:React.FormEvent<HTMLFormElement>){
    event.preventDefault();
    if(!canSaveReplyTokens)return;
    setSavingReplyTokens(true);
    try{
      if(await onSaveMaxReplyTokens(draftReplyTokens))setReplyTokensDraft(null);
    }finally{
      setSavingReplyTokens(false);
    }
  }

  return <dialog ref={dialogRef} className="settings-dialog" onCancel={onClose} onClose={onClose} onClick={event=>{if(event.target===event.currentTarget)onClose();}}>
    <div className="settings-sheet">
      <div className="settings-heading">
        <h2>Settings</h2>
        <button className="icon-button" aria-label="Close settings" onClick={onClose}><Icon name="close"/></button>
      </div>
      <div className="settings-tabs" role="tablist" aria-label="Settings sections">
        {settingsTabs.map(item=>{
          const selected=tab===item.id;
          return <button key={item.id} type="button" role="tab" id={`settings-tab-${item.id}`} data-settings-tab={item.id}
            aria-selected={selected} aria-controls={`settings-panel-${item.id}`} tabIndex={selected?0:-1}
            onClick={()=>selectTab(item.id)} onKeyDown={event=>handleTabKey(event,item.id)}>
            <Icon name={item.icon} size={15}/><span>{item.label}</span>
          </button>;
        })}
      </div>
      <div className="settings-body">
        <div className="settings-panel" role="tabpanel" id="settings-panel-agent" aria-labelledby="settings-tab-agent" hidden={tab!=='agent'}>
          <section className="provider-settings settings-section">
            <header className="settings-section-header">
              <strong>Assistant provider</strong>
              <p>Use Claude Code, Codex, Cursor, OpenCode, or Antigravity with its configured models and accounts, or an Anthropic or OpenRouter API key. CLIs talk to Cadpad through MCP.</p>
            </header>
            <label>Provider
              <select value={agentBackend} onChange={event=>onBackend(event.target.value)}>
                {providers.map(([value,label])=><option key={value} value={value}>{label}</option>)}
              </select>
            </label>
            {managed&&<div className="settings-field-group">
              <p>Cadpad Cloud processes assistant requests using your cloud credits.</p>
              {!cloudSettings?.configured&&<button type="button" disabled={signingInCloud} onClick={onSignInCloud}>{signingInCloud?'Signing in…':'Sign in to Cadpad Cloud'}</button>}
            </div>}
            {!managed&&<>
            <div className="provider-settings-field">Model
              <SearchableModelSelect ariaLabel="Model" value={modelId} options={modelOptions} allowCustom placeholder={api?'Choose a model':'Provider default'} className="settings-model-trigger" loading={models===null} onChange={onModel}/>
            </div>
            {models===null&&<p className="muted">Loading models…</p>}
            <p className="muted">{api?`This model is sent with each ${apiLabel} request.`:'New assistant turns use this model. Provider default keeps the CLI’s own choice.'}</p>
            {!api&&<div className="settings-status" role="status">
              <div className="settings-status-row">
                <span className="settings-status-label">CLI</span>
                <StatusChip tone={cliTone(cli)}>{cliLabel(cli)}</StatusChip>
              </div>
              {cli&&<p className="muted">{cli.detail}{cli.path?` · ${cli.path}`:''}</p>}
              <div className="settings-status-row">
                <span className="settings-status-label">MCP bridge</span>
                <StatusChip tone={bridgeOk?'ok':'bad'}>{bridgeOk?'Available':'Unavailable'}</StatusChip>
              </div>
              <p className="muted">{bridgeOk?'Cadpad configures this connection automatically when launching your agent.':'Modeling requires this connection. Restart Cadpad through the desktop launcher to restore it.'}</p>
              <div className="settings-inline-actions">
                <button type="button" disabled={savingProvider} onClick={onRecheck}>Recheck connection</button>
              </div>
            </div>}
            </>}
            {api&&<div className="settings-field-group">
              <label>{apiLabel} API key<input type="password" value={apiKey} placeholder={providerSettings?.configured?'Saved key · leave blank to keep':'Enter API key'} onChange={event=>onApiKey(event.target.value)} autoComplete="off"/></label>
              {providerSettings?.configured&&<div className="settings-inline-actions">
                <button type="button" className="danger-button" disabled={savingProvider} onClick={onForgetKey}>Remove saved key</button>
              </div>}
            </div>}
          </section>
          <form className="provider-settings settings-section" onSubmit={saveTurnTimeout}>
            <label>Stop after no output (minutes)
              <input type="number" min={1} max={65535} step={1} required aria-describedby={turnTimeoutHelpId}
                value={turnTimeoutDraft??savedTurnTimeout??''} disabled={savedTurnTimeout===undefined||savingTurnTimeout}
                onChange={event=>setTurnTimeoutDraft(event.target.value)}/>
            </label>
            <p className="muted" id={turnTimeoutHelpId}>Stops a turn after this long with no new text or thinking. Writing or thinking resets the timer.</p>
            <div className="settings-inline-actions">
              <button type="submit" disabled={!canSaveTurnTimeout}>
                {savingTurnTimeout?'Saving…':'Save time limit'}
              </button>
            </div>
          </form>
          {api&&<form className="provider-settings settings-section" onSubmit={saveReplyTokens}>
            <label>Max reply length (tokens)
              <input type="number" min={1024} max={200000} step={1024} required aria-describedby={replyTokensHelpId}
                value={replyTokensDraft??savedReplyTokens??''} disabled={savedReplyTokens===undefined||savingReplyTokens}
                onChange={event=>setReplyTokensDraft(event.target.value)}/>
            </label>
            <p className="muted" id={replyTokensHelpId}>Most output the assistant may write in one reply, including thinking and tool calls, for {apiLabel} API requests. Keep it within your model’s output limit. A cut-off reply is retried in smaller steps.</p>
            <div className="settings-inline-actions">
              <button type="submit" disabled={!canSaveReplyTokens}>
                {savingReplyTokens?'Saving…':'Save reply length'}
              </button>
            </div>
          </form>}
          <section className="settings-section">
            <header className="settings-section-header">
              <strong>External agents</strong>
              <p>Launch Cadpad first, then add this configuration to your MCP client.</p>
            </header>
            {!mcpSettings&&<p className="muted">Loading connection details…</p>}
            {mcpSettings&&<>
              <div className="settings-code-panel">
                <div className="settings-code-heading">
                  <span>MCP client configuration</span>
                  <button type="button" onClick={()=>void copyConfig()}>{copied?'Copied':'Copy'}</button>
                </div>
                <textarea readOnly aria-label="MCP client configuration" value={mcpJson}/>
              </div>
              {!mcpSettings.bridge_installed&&<p className="settings-warning">The MCP bridge executable is missing. Restart through the desktop launcher.</p>}
              {!!mcpSettings.sessions.length&&<ul className="external-session-list">
                {mcpSettings.sessions.map(session=><li className="external-session" key={session.id}>
                  <span>{session.client_name}<small>{session.connected?'Connected':'Disconnected'}{session.calls?` · ${session.calls} calls`:''}</small></span>
                  {session.connected&&<button type="button" onClick={()=>onDisconnect(session.id)}>Disconnect</button>}
                </li>)}
              </ul>}
            </>}
          </section>
        </div>
        <div className="settings-panel" role="tabpanel" id="settings-panel-general" aria-labelledby="settings-tab-general" hidden={tab!=='general'}>
          <section className="provider-settings settings-section">
            <header className="settings-section-header">
              <strong>Units</strong>
              <p>How lengths, areas and volumes are shown. Models are always stored in millimetres. You can also switch by clicking the unit at the bottom of the viewer.</p>
            </header>
            <label>Length
              <select value={lengthUnit} onChange={event=>setLengthUnit(event.target.value as LengthUnit)}>
                {(Object.keys(LENGTH_UNIT_LABEL) as LengthUnit[]).map(unit=><option key={unit} value={unit}>{LENGTH_UNIT_LABEL[unit]} ({unit})</option>)}
              </select>
            </label>
          </section>
          <section className="settings-section">
            <header className="settings-section-header">
              <strong>Storage</strong>
              <p>Remove unused caches and trim stored display data. Models, history, recordings and active exports are preserved. Display data can be restored when needed.</p>
            </header>
            <div className="settings-row-action">
              <button type="button" disabled={cleaningCache} onClick={onCleanCache}>{cleaningCache?'Cleaning cache…':'Clean cache'}</button>
            </div>
            <header className="settings-section-header">
              <p className="settings-trash">{trashCount===null?'Open a saved project to see its deleted models.'
                :trashCount?`This project keeps ${trashCount===1?'1 deleted model':`${trashCount} deleted models`}. Each one is removed after 30 days.`:'This project has no deleted models.'}</p>
            </header>
            <div className="settings-row-action">
              <button type="button" disabled={!trashCount} onClick={onEmptyTrash}>Empty trash…</button>
            </div>
          </section>
        </div>
        <div className="settings-panel" role="tabpanel" id="settings-panel-shortcuts" aria-labelledby="settings-tab-shortcuts" hidden={tab!=='shortcuts'}>
          {open&&tab==='shortcuts'&&<ShortcutSettings/>}
        </div>
        <div className="settings-panel" role="tabpanel" id="settings-panel-account" aria-labelledby="settings-tab-account" hidden={tab!=='account'}>
          <section className="provider-settings settings-section">
            <header className="settings-section-header">
              <strong>Cadpad account</strong>
              <p>Manage your Cadpad account and Cadpad Cloud access.</p>
            </header>
            {cloudSettings?.configured?<>
              <div className="settings-account-card">
                <span className="account-avatar-large" aria-hidden="true">{accountInitials(cloudAccount)||'·'}</span>
                <div className="settings-account-identity">
                  {cloudAccount?.name&&cloudAccount.name!==cloudAccount.email&&<strong>{cloudAccount.name}</strong>}
                  <span>{cloudAccount?.email||cloudAccount?.name||'Signed in to Cadpad'}</span>
                </div>
                <StatusChip tone="ok">Signed in</StatusChip>
              </div>
              {cloudAccount&&(cloudAccount.plan||typeof cloudAccount.remaining==='number'||typeof cloudAccount.generation_cost==='number')&&<div className="settings-account-stats">
                {cloudAccount.plan&&<div><span>Plan</span><strong>{accountPlanLabel(cloudAccount)}</strong></div>}
                {typeof cloudAccount.remaining==='number'&&<div><span>Credits remaining</span><strong>{cloudAccount.remaining.toLocaleString()}</strong></div>}
                {typeof cloudAccount.generation_cost==='number'&&<div><span>Credits per request</span><strong>{cloudAccount.generation_cost.toLocaleString()}</strong></div>}
              </div>}
              {(()=>{
                const deviceList=Array.isArray(cloudDevices?.devices)?cloudDevices.devices:[];
                return <div className="settings-devices">
                  <div className="settings-devices-header">
                    <strong>Signed-in devices</strong>
                    {typeof cloudDevices?.max_devices==='number'&&<span className="muted">{deviceList.length} / {cloudDevices.max_devices} devices</span>}
                  </div>
                  {cloudDevicesLoading&&!cloudDevices?<p className="muted">Loading devices…</p>:deviceList.length?<ul className="settings-device-list">
                    {deviceList.map(device=>{
                      const label=device.device_name||device.name||'Unnamed device';
                      const seen=formatDeviceLastUsed(device.last_used||device.last_used_at);
                      const revoking=revokingDeviceId===device.id;
                      return <li key={device.id} className="settings-device-row">
                        <div className="settings-device-meta">
                          <div className="settings-device-title">
                            <strong>{label}</strong>
                            {device.current&&<StatusChip tone="ok">This device</StatusChip>}
                          </div>
                          <small>{[device.platform,seen?`Last used ${seen}`:''].filter(Boolean).join(' · ')}</small>
                        </div>
                        {onRevokeDevice&&<button type="button" className="danger-button" disabled={Boolean(revokingDeviceId)} onClick={()=>onRevokeDevice(device)}>{revoking?'Revoking…':'Revoke'}</button>}
                      </li>;
                    })}
                  </ul>:<p className="muted">No active devices found.</p>}
                </div>;
              })()}
              {cloudHistory.length>0&&<div className="settings-devices settings-cloud-history">
                <div className="settings-devices-header"><strong>Models from images</strong><span className="muted">{cloudHistory.length}</span></div>
                <ul className="settings-device-list">
                  {cloudHistory.map(item=>{
                    const name=item.filename||item.prompt||'Generated model',made=formatDeviceLastUsed(item.created_at??undefined);
                    return <li key={item.id} className="settings-device-row">
                      <div className="settings-device-meta">
                        <div className="settings-device-title"><strong>{name}</strong></div>
                        {made&&<small>{made}</small>}
                      </div>
                      <button type="button" aria-label={`Open ${name}`} onClick={()=>onOpenHistory?.(item)}>Open</button>
                    </li>;
                  })}
                </ul>
              </div>}
              <div className="settings-inline-actions">
                <button type="button" className="danger-button" disabled={signingInCloud} onClick={onForgetCloudKey}>Sign out</button>
              </div>
              <p className="muted">Removes the account key from this device.</p>
            </>:<>
              <div className="settings-inline-actions">
                <button type="button" className="primary-button" disabled={signingInCloud} onClick={onSignInCloud}>{signingInCloud?'Waiting for browser…':'Sign in with browser'}</button>
              </div>
              <p className="muted">Opens cadpad.app in your browser to sign in. Cadpad finishes setup once you approve.</p>
            </>}
          </section>
        </div>
      </div>
      {open&&tab==='agent'&&<div className="settings-footer">
        {api&&providerSettings?.configured&&<span className="muted">{apiLabel} API key saved in {KEY_STORE}</span>}
        <button className="primary-button" disabled={saveDisabled} onClick={onSave}>{savingProvider?'Saving…':'Save settings'}</button>
      </div>}
    </div>
  </dialog>;
}
