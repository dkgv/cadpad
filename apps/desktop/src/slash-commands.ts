import type {IconName} from './ui';

/**
 * A command the user can run by typing `/name` (or one of its aliases) as the
 * whole composer message. Aliases open and select the same row, so `/new` and
 * `/clear` both land on "New chat".
 */
export type SlashCommand={
  id:string;
  /** Primary name, typed without the leading slash. */
  name:string;
  aliases?:string[];
  /** Short human description shown next to the name. */
  description:string;
  icon?:IconName;
  /** Shown but not runnable, e.g. while the assistant is busy. */
  disabled?:boolean;
  /** Why the command is disabled, shown in place of the description. */
  disabledReason?:string;
  /** Takes text: choosing it leaves `/name ` in the composer for the user to finish. */
  takesText?:boolean;
  /** Runs a command that takes no text. */
  run?:()=>void;
};

/** The command query when the whole message is a single `/token`, otherwise null. */
export function slashQuery(value:string):string|null{
  const match=/^\/([^\s/]*)$/.exec(value);
  return match?match[1]:null;
}

/**
 * Commands whose name or alias starts with `query`, best first: exact name or
 * alias matches, then name prefixes, then alias prefixes, then the given order.
 */
export function matchSlashCommands(commands:SlashCommand[],query:string):SlashCommand[]{
  const needle=query.toLocaleLowerCase();
  const score=(command:SlashCommand)=>{
    const name=command.name.toLocaleLowerCase();
    const aliases=(command.aliases??[]).map(alias=>alias.toLocaleLowerCase());
    if(name===needle||aliases.includes(needle))return 0;
    if(name.startsWith(needle))return 1;
    if(aliases.some(alias=>alias.startsWith(needle)))return 2;
    return -1;
  };
  return commands
    .map((command,index)=>({command,index,score:score(command)}))
    .filter(entry=>entry.score>=0)
    .sort((a,b)=>a.score-b.score||a.index-b.index)
    .map(entry=>entry.command);
}
