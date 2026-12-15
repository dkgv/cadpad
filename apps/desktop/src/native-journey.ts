/**
 * The real project journey (U12), step by step: first launch, a rotor, twisted
 * blades asked for in chat, seven blades changed to nine, the bore edited, four
 * instances inserted, one edited, a modified STL, then sharing and reopening
 * offline with the network disconnected. Every step after the first run must work
 * without AI or code entry, and the same journey repeats with scripts blocked to
 * show review, recovery or a clear unavailable state.
 */

export type JourneyActor='explorer'|'viewport'|'controls'|'chat'|'share';
export type BlockedState='review'|'recovery'|'unavailable';

export type JourneyStep={
  id:string;
  title:string;
  actor:JourneyActor;
  /** What the user does, in product words. */
  request:string;
  /** What the user must see afterwards. */
  expected:string[];
  /** Must work with the network disconnected. */
  offline:boolean;
  /** Needs connectivity the first time it runs. */
  needsNetwork:boolean;
  /** Never true: the journey is completed through controls and chat alone. */
  needsCodeEntry:false;
  /** Step that repeats with scripts blocked, and the state it must reach. */
  blocked?:{state:BlockedState;expected:string[]};
  /** Evidence slot for the run: screenshot or recording. */
  evidence?:string;
};

export const projectJourney:readonly JourneyStep[]=[
  {
    id:'first-launch',title:'First launch',actor:'explorer',
    request:'Start Cadpad with no project open and choose New project.',
    expected:['The welcome screen offers New project and Open project.','A new project opens with an empty Models tree and no model loaded.'],
    offline:true,needsNetwork:false,needsCodeEntry:false,
  },
  {
    id:'create-rotor',title:'Create a rotor',actor:'explorer',
    request:'New model in the rotor folder, shaped as a rotor with seven blades.',
    expected:['rotor.cadpad appears in Models under its folder.','Parts lists the rotor with seven blades, each with its own name.','The blade count reads 7.'],
    offline:true,needsNetwork:false,needsCodeEntry:false,
  },
  {
    id:'twisted-blades',title:'Request twisted blades in chat',actor:'chat',
    request:'In chat: give the rotor twisted blades.',
    expected:['Describe change previews the blades twisted and untwisted, side by side.','The summary names the affected parts and the dimensions that change.','Applying keeps the rotor valid and offers Undo.'],
    offline:false,needsNetwork:true,needsCodeEntry:false,
    blocked:{state:'review',expected:['The request is not applied while generated geometry is not allowed.','The notice offers Inspect only and Allow regeneration.']},
  },
  {
    id:'blades-7-to-9',title:'Change seven blades to nine',actor:'controls',
    request:'Change the blade count from 7 to 9 and apply.',
    expected:['Blade count reads 9 after the change.','Parts lists nine blades with distinct names.'],
    offline:true,needsNetwork:false,needsCodeEntry:false,
  },
  {
    id:'edit-bore',title:'Edit the bore',actor:'controls',
    request:'Type a new bore diameter on the bore step and leave the field.',
    expected:['The bore shows the new diameter in millimetres.','The rotor rebuilds once and the bore step stays selected.'],
    offline:true,needsNetwork:false,needsCodeEntry:false,
  },
  {
    id:'four-instances',title:'Insert four instances',actor:'viewport',
    request:'Insert four instances of the blade part in the rotor.',
    expected:['Occurrences lists four blades with distinct names.','Editing one offers Edit all and Make independent before it changes anything.'],
    offline:true,needsNetwork:false,needsCodeEntry:false,
  },
  {
    id:'edit-one-instance',title:'Edit one instance',actor:'controls',
    request:'Change the twist of the first blade occurrence.',
    expected:['Make independent states that three other instances share the definition before it is applied.','Confirming leaves the other three blades unchanged.'],
    offline:true,needsNetwork:false,needsCodeEntry:false,
  },
  {
    id:'modify-stl',title:'Modify an STL',actor:'explorer',
    request:'Replace the referenced bracket STL with a modified file.',
    expected:['The imported file shows the new contents and the steps that use it rebuild.','The earlier revision stays available to go back to.'],
    offline:true,needsNetwork:false,needsCodeEntry:false,
    blocked:{state:'recovery',expected:['The imported change is reported against the model that uses it.','Restore or Retry is offered without asking for a script file.']},
  },
  {
    id:'share-reopen-offline',title:'Share and reopen offline',actor:'share',
    request:'Export the project as a share, disconnect the network, then reopen the share.',
    expected:['The share lists the models and user assets it contains before writing.','With the network disconnected every saved edit is present: twisted blades, nine blades, the new bore and four instances.','Regeneration and export need no AI and no code entry.'],
    offline:true,needsNetwork:false,needsCodeEntry:false,
  },
  {
    id:'scripts-blocked',title:'Repeat with scripts blocked',actor:'explorer',
    request:'Repeat the reopen with generated geometry not allowed to run.',
    expected:['Parts, steps and parameters stay readable for inspection.','Export of a result that needs regenerated geometry is blocked.','Allow regeneration rebuilds and export becomes available again.'],
    offline:true,needsNetwork:false,needsCodeEntry:false,
    blocked:{state:'unavailable',expected:['The project reports that generated geometry is not running.','Nothing offers code entry or a script file to locate.']},
  },
];

export function journeyStep(id:string,steps:readonly JourneyStep[]=projectJourney){
  return steps.find(step=>step.id===id)??null;
}

/** Steps that must work with the network disconnected and no AI. */
export function offlineJourney(steps:readonly JourneyStep[]=projectJourney){
  return steps.filter(step=>step.offline);
}

/** Anything that would break the journey: code entry, a missing expectation, or a network need while offline. */
export function journeyProblems(steps:readonly JourneyStep[]=projectJourney){
  const problems:string[]=[];
  for(const step of steps){
    if(step.needsCodeEntry!==false)problems.push(`${step.id} asks for code entry.`);
    if(!step.expected.length)problems.push(`${step.id} has no expected result.`);
    if(step.offline&&step.needsNetwork)problems.push(`${step.id} must work offline but needs a network.`);
    if(step.blocked&&!step.blocked.expected.length)problems.push(`${step.id} has no blocked-state expectation.`);
  }
  return problems;
}

export type JourneyRecord={id:string;done:boolean;evidence?:string};
export type JourneyOutcome={
  done:string[];
  pending:string[];
  /** Recorded ids that are not part of the journey. */
  unknown:string[];
  problems:string[];
  complete:boolean;
};

/** Summarise a run: the journey is complete only when every step is done and nothing breaks it. */
export function evaluateJourney(records:readonly JourneyRecord[],steps:readonly JourneyStep[]=projectJourney):JourneyOutcome{
  const byId=new Map(records.map(record=>[record.id,record]));
  const done=steps.filter(step=>byId.get(step.id)?.done===true).map(step=>step.id);
  const pending=steps.filter(step=>byId.get(step.id)?.done!==true).map(step=>step.id);
  const known=new Set(steps.map(step=>step.id));
  const unknown=records.filter(record=>!known.has(record.id)).map(record=>record.id);
  const problems=journeyProblems(steps);
  return {done,pending,unknown,problems,complete:pending.length===0&&!problems.length};
}
