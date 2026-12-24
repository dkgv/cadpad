import type {Display} from 'three-cad-viewer';

/** Every action three-cad-viewer 5.1.3 binds to a single key by default. */
const ACTIONS=['axes','axes0','grid','gridxy','perspective','transparent','blackedges','reset','resize',
  'iso','front','rear','top','bottom','left','right','explode','zscale','distance','properties','select',
  'help','play','stop','tree','clip','material','zebra','studio'];

/**
 * Viewer keymap without single-key shortcuts. The canvas keeps focus after a click, so they
 * ran on keys meant for something else. An undefined entry overrides the default and binds
 * nothing. The modifier keys used with the mouse keep their defaults.
 */
export const NO_ACTION_KEYS:Record<string,undefined>=Object.fromEntries(ACTIONS.map(action=>[action,undefined]));

/**
 * The shape filter also listens for a, v, e, f and s on the whole document while the advanced
 * tools are open, even in text fields. It registers this property when shown, so replace it first.
 */
export function disableShapeFilterKeys(display:Display){
  const filter=display.shapeFilterDropDownMenu as unknown as {keybindSelect:()=>void}|undefined;
  if(filter)filter.keybindSelect=()=>{};
}
